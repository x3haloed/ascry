# Ascry
**Ascry** — /əˈskraɪ/ — **uh-SCRY**
to see afar

Ascry is an open-source remote desktop for accessing your own computers. The
publication-ready target is any-to-any hosting and connection across macOS,
Windows, and popular Linux distributions, from high-performance local streaming
to constrained remote links.

The project is at its foundation stage. Its native core is a Rust workspace;
capture, input, media, transport, and user-interface decisions will be made from
working evidence rather than fixed up front.

## Build

Install the stable Rust toolchain, then run:

```sh
cargo test --workspace
cargo run --bin ascry
```

The executable currently probes the baseline capabilities of the build target.
Native CI also publishes commit-addressed optimized binaries for Ubuntu,
macOS, and Windows; see [docs/builds.md](docs/builds.md).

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

## Prototype live viewer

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
```

`host-init` refuses to overwrite an existing configuration or identity. The
doctor command resolves the bind address, captures the physical console, opens
the input backend, and reports the configured device names and capture timing.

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

Press Escape or close the window to disconnect.

While the viewer is focused, its pointer, buttons, wheel, and common
keyboard keys control the authorized Linux X11 console. Escape is sent to the
remote computer; close the viewer window to disconnect. Moving focus away from
the viewer releases all remotely held keys and buttons.

The prototype adapts ordinary desktop updates by sending a QOI-encoded changed
region when it is smaller than a complete frame, an unchanged marker for a
static desktop, and a complete frame when broad changes make that cheaper.

The Linux viewer was exercised in the real Debian X11 graphical session on
2026-08-13. Current implemented roles are Linux and macOS host/client plus a
Windows client build; Windows hosting and live Windows validation remain in
progress. The macOS compatibility host requires Screen Recording and
Accessibility permission for capture and input respectively.

## Linux host autostart

The repository includes a systemd user-service template for development hosts.
Install an optimized binary and unit with:

```sh
install -Dm755 target/release/ascry ~/.local/bin/ascry
install -Dm644 packaging/linux/ascry-host.service \
  ~/.config/systemd/user/ascry-host.service
```

Use `host-init` above instead of installing the example configuration when
starting fresh. Repeat `authorized_client = DEVICE_NAME PUBLIC_KEY` for each
personal computer that may connect. Removing a line revokes that device the
next time the service starts. Then enable the host:

```sh
systemctl --user daemon-reload
systemctl --user enable --now ascry-host.service
systemctl --user status ascry-host.service
```

The service stays available across sequential viewer sessions and restarts if
the host process fails. This X11 path controls the logged-in physical-console
session; after a reboot, that graphical session must exist (for example through
the machine owner's normal login or deliberately configured auto-login).
Pre-login and monitor-free desktops remain publication-readiness work.
