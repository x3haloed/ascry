# Ascry
**Ascry** — /əˈskraɪ/ — **uh-SCRY**
to see afar

<img width="1392" height="904" alt="Screenshot 2026-12-04 at 8 49 36 PM" src="https://github.com/user-attachments/assets/384fd72b-a3ad-47b9-9da6-fbaf85771729" />
<img width="1392" height="904" alt="Screenshot 2026-12-04 at 8 49 14 PM" src="https://github.com/user-attachments/assets/01ec94c8-cb31-480c-99f0-1b7dced08ba7" />

Ascry is an open-source remote desktop for accessing your own computers. The
publication-ready target is any-to-any hosting and connection across macOS,
Windows, and popular Linux distributions, from high-performance local streaming
to constrained remote links.

The project is at its foundation stage. Its native core and graphical
application are a Rust workspace; capture, input, media, transport, and
user-interface decisions are made from working evidence rather than fixed up
front.

## Build

Install the stable Rust toolchain, then run:

```sh
cargo test --workspace
cargo run --bin ascry
```

Running Ascry without arguments opens the graphical application. Its first
integrated Beta flow can discover a computer advertising a pairing window,
compare a three-word security phrase on both screens, authorize access on the
host, and remember the newly trusted computer. Existing diagnostic and service
commands remain available to development builds.

Native CI also publishes commit-addressed optimized binaries for Ubuntu,
macOS, and Windows; see [docs/builds.md](docs/builds.md).
The requirement-by-requirement personal-access alpha audit is maintained in
[docs/alpha-readiness.md](docs/alpha-readiness.md).
Linux system-level login-screen access and its current validation limits are
documented in [docs/linux-console-access.md](docs/linux-console-access.md).
The next milestone and its real-use acceptance criteria are defined in
[docs/beta-target.md](docs/beta-target.md).

## License

Ascry is dual-licensed under the [MIT license](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE), at your option.

On an X11 Linux host, capture one frame from the physical console with:

```sh
DISPLAY=:0 cargo run --bin ascry -- capture ascry-frame.ppm
```

The capture probe writes an uncompressed RGB PPM image so the OS capture path
can be evaluated independently from future codec and transport choices.

Measure full-frame capture independently from file, codec, and network costs:

```sh
DISPLAY=:0 cargo run --release --bin ascry -- benchmark-capture 120
```

On Windows, enumerate hardware H.264 encoders that accept NV12 input and report
whether each transform can share a D3D11 device:

```powershell
ascry.exe probe-hardware-codecs
ascry.exe benchmark-hardware-h264 1920 1080 120 20000000
```

## Prototype live viewer

### Portable macOS app

Build an ad-hoc-signed universal app for Apple Silicon and Intel Macs (pass
`arm64` instead for an Apple Silicon-only build):

```sh
./packaging/macos/package-app.sh
```

The resulting `dist/Ascry-VERSION-macos-universal.zip` can be moved to another
Mac, unzipped, and dragged into Applications. Published builds are attached to
the repository's GitHub releases; see [docs/builds.md](docs/builds.md#macos-releases).
Because this preview is not notarized, macOS blocks the first launch of a
downloaded copy; allow it under **System Settings → Privacy & Security → Open
Anyway**.
Choosing **Allow access to this Mac** installs and starts the per-user host
automatically; a separate terminal installation is not required. On macOS,
Ascry verifies Screen Recording and Accessibility permission first and does not
claim the computer is ready to leave until both viewing and control are allowed.
The permission-bearing component is installed once as
`~/Applications/Ascry Host.app`. Routine updates to the ordinary Ascry app do
not replace that host agent, so its macOS privacy identity remains stable. Host
agent updates are deliberately separate because changing that unsigned binary
can require the owner to approve Screen Recording and Remote Control again.

The current prototype streams independently decodable QOI frames over a
versioned, receiver-paced protocol inside a mutually identified Noise XX
session. It suppresses unchanged frames and binds to loopback by default.

Create persistent identities once on the host and client. Each command prints
the identity's public key; the private key remains in the named file:

```sh
# Run separately on each endpoint.
cargo run --release --bin ascry -- identity create ascry-identity.key
```

For a durable host, initialize its private identity and first named client
authorization without hand-editing key material:

```sh
cargo run --release --bin ascry -- \
  host-init ~/.config/ascry/host.conf macbook CLIENT_PUBLIC_KEY
cargo run --release --bin ascry -- \
  doctor host ~/.config/ascry/host.conf
cargo run --release --bin ascry -- \
  install-host ~/.config/ascry/host.conf
```

`host-init` refuses to overwrite an existing configuration or identity. The
doctor command resolves the bind address, captures the physical console, opens
the input backend, and reports the configured device names and capture timing.
`install-host` copies the currently running optimized binary to a stable
per-user location and writes a native systemd user unit, macOS LaunchAgent, or
Windows Task Scheduler definition; it refuses to overwrite an existing
installation and prints the activation command.

Durable configurations created by `host-init` append lifecycle and session
errors to `host.log` beside the configuration. This makes unattended failures
inspectable over SSH even when a platform service owns the interactive console.
Authenticated viewers send `ReleaseAll` followed by an explicit disconnect
message when closed, so intentional exits are recorded as `disconnected` while
process crashes, link loss, and legacy EOFs remain visible as session errors.

On an X11 Linux host:

```sh
DISPLAY=:0 cargo run --release --bin ascry -- \
  serve ascry-identity.key CLIENT_PUBLIC_KEY 127.0.0.1:4949 30
```

Forward the port from a macOS client:

```sh
ssh -N -L 4949:127.0.0.1:4949 your-linux-host
```

Then launch the viewer on macOS or Linux in another terminal:

```sh
cargo run --release --bin ascry -- \
  view ascry-identity.key HOST_PUBLIC_KEY 127.0.0.1:4949
```

For routine reconnection, create a durable client profile once. The command
creates a private client identity beside the profile and prints the public key
to authorize on the host:

```sh
cargo run --release --bin ascry -- \
  client-init ~/.config/ascry/my-desktop/client.conf HOST_PUBLIC_KEY HOST:4949
cargo run --release --bin ascry -- \
  doctor client ~/.config/ascry/my-desktop/client.conf
```

Add the printed key to the host as a named `authorized_client`, restart the
host, and future connections require only the profile path:

```sh
cargo run --release --bin ascry -- \
  connect ~/.config/ascry/my-desktop/client.conf
```

Install the optimized client binary to its stable per-user location and create
a native launcher with:

```sh
cargo run --release --bin ascry -- \
  install-client ~/.config/ascry/my-desktop/client.conf "My Desktop"
```

This creates a macOS `.command` launcher in `~/Applications`, a Linux desktop
entry in `~/.local/share/applications`, or a Windows `.cmd` launcher on the
current user's Desktop. The launcher name is deliberately restricted to simple
ASCII letters, numbers, spaces, hyphens, and underscores. Installation never
overwrites a launcher or a different binary; an identical binary already used
by an Ascry host is safely reused.

To update an existing shared host/client installation, run the newly built or
downloaded binary—not the installed copy:

```sh
./new-ascry upgrade-installed # client-only installation
./new-ascry upgrade-host      # replace and restart an installed host
```

The updater copies beside the destination, executes that exact staged binary as
a non-GUI platform smoke test, and atomically replaces the installed file only
after it passes.
Before changing the shared binary, `upgrade-host` verifies that the systemd,
launchd, or Windows scheduled-task host is actually registered and running; a
client-only installation therefore remains untouched. It then restarts that
supervisor after replacement.
On Windows it stops the interactive host at the last responsible moment so the
executable can be replaced, retries while Windows releases its image handle,
and starts the old host again if replacement fails.

The profile pins the expected host identity, so changing DNS, VPN, or forwarded
addresses cannot silently substitute another host. Profile and key creation
refuse to overwrite existing files. On Unix they are created with owner-only
permissions. An address can be a DNS name, IPv4 endpoint, or bracketed IPv6
endpoint; `doctor client` shows every address it currently resolves to without
opening a remote session. When a name has multiple records, connection attempts
are bounded and fall through to the next address; IPv4 is tried before IPv6 to
avoid long stalls from globally advertised but locally unreachable IPv6 records
common on mixed home and VPN networks. The pinned host key—not address family or
DNS—is still the authority.

Routine profiles retry an interrupted or initially unavailable session for 60
seconds. A successfully rendered session resets that outage window, so a later
Wi-Fi handoff, VPN interruption, or host restart gets a fresh recovery period.
Set `reconnect_seconds = 0` in a profile for one-shot behavior, or choose a
bounded value up to 3600 seconds. Individual session reads and writes have a
15-second liveness deadline so a silently broken path reaches recovery instead
of waiting for the operating system's much longer TCP timeout. Closing the
viewer window remains an intentional disconnect and never reconnects.

If the host is intentionally reachable only through SSH, create a managed-tunnel
profile instead:

```sh
cargo run --release --bin ascry -- \
  client-init-ssh ~/.config/ascry/my-linux/client.conf \
  HOST_PUBLIC_KEY 127.0.0.1:4951 user@ssh-host 127.0.0.1:4949 \
  ~/.ssh/id_ed25519
```

The SSH identity argument is optional; omit it to use normal OpenSSH agent and
configuration resolution. `connect` starts OpenSSH directly without a shell,
requires batch mode and successful forwarding, binds only to loopback, and
tears the tunnel down with the viewer. A small child supervisor watches a
parent-owned pipe, so it also removes SSH if the viewer crashes or is terminated.

Close the viewer window to disconnect.

While interacting with the viewer, its pointer, buttons, wheel, and common
keyboard keys control the authorized Linux X11 console. Escape is sent to the
remote computer; close the viewer window to disconnect. Moving focus away from
the viewer releases all remotely held keys and buttons.

The familiar local paste shortcut—Command+V on macOS, Ctrl+V on Windows and
Linux—reads up to one MiB of UTF-8 text from the client clipboard, carries it
inside the existing authenticated session, places it on the host's physical
console clipboard, and invokes the host platform's normal paste shortcut. It
does not continuously synchronize either clipboard or transfer images/files.

The viewer opens a visible status surface before its first network attempt, so
an unavailable VPN or host does not leave a graphical launcher apparently doing
nothing. The same window can be resized freely; **Display → Match Host Aspect
Ratio** snaps it to the host display's proportions only when requested.
Its title reports connecting or reconnecting state, then delivered frames,
changed-screen updates, target cadence, and bandwidth. After a transient link
loss or host restart, it remains responsive and resumes the authenticated
session when recovery succeeds; closing it during recovery cancels further
attempts.

The prototype adapts ordinary desktop updates by sending a QOI-encoded changed
region when it is smaller than a complete frame, an unchanged marker for a
static desktop, and a complete frame when broad changes make that cheaper. A
transport-independent receiver policy also lowers its requested cadence after
sustained slow changed frames and recovers gradually after responsive delivery.

The Linux viewer was exercised in the real Debian X11 graphical session on
2026-08-13. Linux and macOS host/client roles are live-verified. A native
Windows host was built with MSVC, installed as an interactive-logon task, and
served its physical console to an authenticated macOS viewer. Authenticated
pointer probes also moved the Windows physical-console pointer to independently
observed coordinates; a non-destructive Left Shift probe was independently
observed down and released in the Windows interactive session. In the reverse
direction, the Windows viewer authenticated to the Linux host and a touch drag
moved the Linux physical-console pointer, verifying Windows client viewing and
input.
The macOS compatibility host requires Screen Recording and Accessibility
permission for capture and input respectively.

A persistent macOS client profile was also live-verified against the Windows
host: `connect` authenticated using only the profile path and delivered roughly
26–28 static-desktop polls/s at approximately 0.01 Mbit/s. This is the preferred
routine connection path; the explicit `view` arguments remain useful for probes
and automation. The installed macOS launcher was subsequently opened through
the normal application-launch path and established the same named, authenticated
Windows session from the stable installed binary. Windows client installation
was independently exercised against an isolated per-user layout; its copied
binary matched the native release hash and its Desktop launcher resolved the
expected profile.

The installed macOS `Linux Resident` launcher was additionally verified through
an automatically managed SSH tunnel to the Linux host. Linux authenticated its
dedicated `macbook` identity against the 1024×768 physical X11 console. A forced
viewer termination then removed both the tunnel supervisor and OpenSSH child
within two seconds, demonstrating cleanup beyond the normal close-window path.

## Unattended host autostart

After `host-init` and `doctor host` succeed, install the current optimized
binary and native per-user service with:

```sh
cargo run --release --bin ascry -- \
  install-host ~/.config/ascry/host.conf
```

The generated Linux unit exports an explicitly configured `display` as
`DISPLAY`, so clipboard access uses the same desktop as capture and input.

On Linux, activate the generated systemd user service:

```sh
systemctl --user daemon-reload
systemctl --user enable --now ascry-host.service
systemctl --user status ascry-host.service
```

On macOS, log out and back in or bootstrap the generated LaunchAgent using the
command printed by `install-host`. Screen Recording and Accessibility access
must be granted to the stable installed binary, not only to a development
terminal.

On Windows, run the printed `schtasks /Create` command. The generated task
starts at the owner's interactive logon without elevation, so it can reach the
physical console while preserving Windows' integrity boundary. It stores no
account password and does not run as SYSTEM.

Touch-oriented setup helpers live in `packaging/windows`: `finish-setup.cmd`
self-elevates only to register and start the least-privilege host task.

Repeat `authorized_client = DEVICE_NAME PUBLIC_KEY` in `host.conf` for each
personal computer that may connect. Revoke a device atomically and reload the
installed host with:

```sh
ascry host-revoke ~/.config/ascry/host.conf travel-laptop
```

To enroll a new owned device without copying public keys or editing the host
configuration, open a separate one-shot pairing listener on the host:

```sh
ascry pair-host ~/.config/ascry/host.conf 0.0.0.0:4950 home-host:4949 "Home computer"
```

It prints one `ascry-pair-v1|...` invitation and waits for one connection for at
most five minutes. During that window it advertises `_ascry-pair._tcp` through
standard local-network mDNS/DNS-SD and answers UDP broadcast discovery. The
graphical application and `ascry discover` search both transports and merge
duplicate endpoints. If discovery is unavailable, choose **Enter its address**
while searching or after a search error, then enter a hostname or IP address
(optionally with a pairing port, default 4950). This uses the same verification
phrase and explicit host approval as selecting a nearby computer.

Selecting a discovered computer establishes an encrypted but not-yet-trusted
Noise XX channel. Both computers derive the same three-word verification phrase
from that exact handshake. After comparing the words, approve only on the host;
the client waits without requiring a code to be copied or typed. The diagnostic
CLI exposes this flow as:

```sh
ascry pair-nearby ~/.config/ascry/home/client.conf travel-laptop HOST:4950
```

Transfer the complete invitation to the new device through
an existing private channel, then run:

```sh
ascry pair ~/.config/ascry/home/client.conf travel-laptop 'INVITATION'
```

The client creates its identity and pinned profile only after the host
acknowledges the authenticated pairing. The host atomically adds the device and
refreshes its installed service before acknowledging, preserving compatibility
with older hosts that cache their allowlists. If that refresh fails, the new
authorization is rolled back so pairing can be retried. See
[pairing and discovery](docs/pairing-discovery.md) for behavior and verification.
The invitation contains a bearer secret: do not
post it publicly. It authorizes only one pairing attempt, expires when the
command exits, and never changes the normal host listener's rule that a client
must already be listed.

Hosts default to `media = adaptive-qoi`, which is independently decodable and
works on weak systems. Set `media = h264` to opt into inter-frame video. Windows
uses same-device Desktop Duplication, GPU color conversion, and Media Foundation
hardware H.264 when this mode is selected; Linux and macOS currently retain the
portable software reference encoder. The authenticated client advertises both
families and rejects any selection outside its offer. H.264 viewers keep at most
two frame requests outstanding to overlap decode with host production, while
Adaptive QOI retains one-request backpressure for constrained links.
Protocol v5 frame requests also carry a receiver-selected bitrate from 250 to
100,000 kbit/s. The current host clamps video to 20,000 kbit/s; the delivery
controller halves both cadence and bitrate after sustained slow changed frames,
never dropping below 2 fps or 500 kbit/s, and recovers each gradually. Windows
applies bitrate changes to its running hardware transform. The portable H.264
fallback starts a new random-access encoder stream when the target changes.

After negotiation, the host separates the authenticated session's ordered
Noise send and receive directions. Its receive loop can therefore apply input
while a bounded worker paces, captures, and encodes video; no second listener,
control credential, or unauthenticated input path is introduced. To verify this
boundary against a physical console, queue two video requests and then send one
known pointer position with:

```sh
ascry input-video-probe CLIENT_KEY HOST_PUBLIC_KEY HOST:4949 32768 32768
```

The host's first pointer observation records `video_requests_in_flight`; a
positive value proves input reached the physical console before the queued
video work completed. This diagnostic moves the real pointer.

For repeatable automation through the actual native viewer, use
`ascry drive CLIENT_CONFIG_PATH NEW_OUTPUT_DIRECTORY`. It accepts ordered JSON
input commands on stdin and can capture decoded viewer frames. The paired
profile and existing encrypted session remain the authorization boundary.
See [viewer automation](docs/viewer-automation.md) for the protocol, Python
driver, and repeatable window-drag trial.

For reproducible visual verification without opening a viewer, capture one
authenticated, negotiated remote frame to a new PPM file:

```sh
ascry remote-capture CLIENT_KEY HOST_PUBLIC_KEY HOST:4949 remote-console.ppm
```

The command refuses to overwrite an existing file and waits through up to two
seconds of initial black or unchanged frames while applying incremental
updates. The image contains the owner's desktop and must be protected like a
screenshot. `key-chord-probe` complements the single-key diagnostic when a
safe shortcut must be verified; it sends explicit key-up events followed by
`ReleaseAll`.

For bounded automation that must type through the same physical-key input path,
`text-probe` accepts 1–2048 printable ASCII bytes:

```sh
ascry text-probe CLIENT_KEY HOST_PUBLIC_KEY HOST:4949 'printable text'
```

It is authenticated, adds no clipboard or command-execution protocol, and
releases every key plus a final `ReleaseAll`. Its effect depends on the focused
application and active keyboard layout, just like local typing.

`clipboard-paste-probe` exercises the separate UTF-8 clipboard path without a
viewer. It changes the host clipboard and invokes paste in the focused remote
application, so use only disposable text and a known-safe focus target.
The optional `--dismiss-overlay` argument first sends and releases Escape in the
same authenticated session. It exists for reproducible testing when another
remote-view product raises a transient notification on connection; because
Escape can close dialogs or cancel work, the option is never implicit.

`stream-benchmark` accepts optional frame-count and bitrate arguments, making
the actual encrypted codec path reproducible at a constrained target:

```sh
ascry stream-benchmark CLIENT_KEY HOST_PUBLIC_KEY HOST:4949 120 500
```

For a reproducible constrained-link check without privileged traffic shaping,
run the loopback-only one-session proxy and the production-policy benchmark in
separate terminals:

```sh
ascry throttle-once 127.0.0.1:4952 HOST:4949 2000
ascry stream-adaptation-benchmark CLIENT_KEY HOST_PUBLIC_KEY 127.0.0.1:4952 300
```

The proxy treats the Noise session as opaque bytes and limits only downstream
throughput; endpoint authentication and encryption remain end to end. Append
`20000 8` to the proxy command to raise the limit to 20 Mbit/s after eight
seconds and exercise recovery in the same session.

Windows GPU diagnostics must execute in the logged-in graphical session, not
through an SSH service session. Temporarily add
`startup_capture_conversion_frames = 120` to `host.conf` and restart the
installed host to benchmark Desktop Duplication through GPU BGRA-to-NV12
conversion. The result is appended to `host.log`; remove the setting after the
measurement. Values are restricted to 1–10000 frames.

The service stays available across sequential viewer sessions and restarts if
the host process fails. Current Linux, macOS, and Windows services control the
logged-in physical-console session; after a reboot, that graphical session
must exist (for example through the machine owner's normal login or
deliberately configured auto-login). Pre-login and monitor-free desktops
remain publication-readiness work.

### Automatic performance tuning scope

The current energy/cadence campaign targets macOS. Its hardware decoding,
ScreenCaptureKit freshness/waiting, and native visibility work are documented in
[automatic performance tuning](docs/automatic-performance.md) and
[stream scheduling](docs/stream-scheduling.md), including measured results and
validation limits. Linux and Windows retain their existing supported paths;
their energy behavior, native visibility handling and presentation have not been
tuned by this campaign. Protocol 6 requires updating host and viewer together.
